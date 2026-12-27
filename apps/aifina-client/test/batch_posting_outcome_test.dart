/// Targeted tests for B57a confirmed batch posting outcome, read-only history,
/// Z145/Z146/Z147 recovery, rollback guard, narrow back focus, and live HTTP contract parity.
library;

import 'package:aifina_client/src/bank/batch_posting_controller.dart';
import 'package:aifina_client/src/bank/batch_posting_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _connId = 'pay_01J00000000000000000000009';

String _txId(int i) => 'btx_01J0000000000000000000${i.toString().padLeft(2, '0')}';

PostingBatchRecord _build47Batch({
  required String intentKey,
  required int postedCount,
  bool closeLastPeriod = false,
  String confirmedDigest = 'sha256:batch47',
  String? priorBatchIntentKey,
  String? stoppedReason,
}) {
  final rows = List<PostingBatchRow>.generate(47, (i) {
    final BatchRowOutcome outcome;
    if (i < postedCount) {
      outcome = BatchRowOutcome(
        kind: BatchRowOutcomeKind.posted,
        postingGroupId: 'grp_$i',
        journalEntryId: 'jrn_$i',
        sealedEntryCount: 1,
        postedRevision: 2,
      );
    } else if (closeLastPeriod && i == 46) {
      outcome = const BatchRowOutcome(
        kind: BatchRowOutcomeKind.periodClosed,
        period: '2026-11',
        code: 'aifina.ledger.period_closed',
        detail: 'Period 2026-11 is locked',
      );
    } else {
      outcome = const BatchRowOutcome(
        kind: BatchRowOutcomeKind.open,
        reason: 'network_interrupted',
      );
    }
    return PostingBatchRow(
      txId: _txId(i),
      draftId: 'doc_01J0000000000000000000${i.toString().padLeft(2, '0')}',
      expectedRevision: 1,
      accountCode: '60.01',
      attemptKey: '$intentKey:${_txId(i)}',
      postingDate: closeLastPeriod && i == 46 ? '2026-11-30' : '2026-12-21',
      amountMinor: '10000',
      currency: 'RUB',
      isCredit: false,
      outcome: outcome,
    );
  });
  final refused = rows.where((r) => r.outcome.isRefused).length;
  final open = rows.where((r) => r.outcome.kind == BatchRowOutcomeKind.open).length;
  return PostingBatchRecord(
    version: 1,
    orgId: _orgA,
    connectionId: _connId,
    intentKey: intentKey,
    queueIntentKey: 'q_z145',
    priorBatchIntentKey: priorBatchIntentKey,
    confirmedDigest: confirmedDigest,
    actorId: 'act_chief',
    roleId: 'chief_accountant',
    policyEpoch: 7,
    lastConfirmedVersion: postedCount + refused,
    postedAtMs: 1766300000300,
    stoppedReason: stoppedReason,
    rows: rows,
    postedGroupCount: postedCount,
    refusedCount: refused,
    openCount: open,
    postedByCurrency: const {},
    paymentOrdersCreated: 0,
    replayed: false,
  );
}

final class _FakeBatchSource implements BatchPostingDataSource {
  Future<PostingBatchRecord> Function(String intentKey)? onRead;
  Future<PostingBatchRecord> Function(String intentKey, String digest, String? priorKey)? onPost;
  int readCalls = 0;
  int postCalls = 0;

  @override
  Future<PostingBatchRecord> readBatchStatus({
    required String orgId,
    required String intentKey,
  }) async {
    readCalls++;
    return onRead!(intentKey);
  }

  @override
  Future<PostingBatchRecord> postConfirmedBatch({
    required String orgId,
    required String intentKey,
    required String queueIntentKey,
    String? priorBatchIntentKey,
    required List<ConfirmedQueueItem> confirmedItems,
    required String confirmedDigest,
    bool? postingEnabled,
    required int postedAtMs,
  }) async {
    postCalls++;
    return onPost!(intentKey, confirmedDigest, priorBatchIntentKey);
  }
}

void main() {
  test('HttpBatchPostingDataSource hits live posting-batches routes and parses snake_case outcomes', () async {
    final recorded = <Map<String, Object?>>[];
    final source = HttpBatchPostingDataSource(
      send: (method, path, {body, idempotencyKey}) async {
        recorded.add({'method': method, 'path': path, 'idempotencyKey': idempotencyKey});
        return <String, Object?>{
          'data': <String, Object?>{
            'version': 1,
            'orgId': _orgA,
            'connectionId': _connId,
            'intentKey': 'bat_http_1',
            'queueIntentKey': 'q_1',
            'confirmedDigest': 'sha256:d1',
            'actorId': 'act_1',
            'roleId': 'chief_accountant',
            'policyEpoch': 7,
            'lastConfirmedVersion': 2,
            'postedAtMs': 1766300000500,
            'stoppedReason': null,
            'rows': <Object?>[
              <String, Object?>{
                'txId': _txId(0),
                'draftId': 'doc_0',
                'expectedRevision': 1,
                'accountCode': '60.01',
                'attemptKey': 'att_0',
                'postingDate': '2026-12-21',
                'amountMinor': '10000',
                'currency': 'RUB',
                'isCredit': false,
                'outcome': <String, Object?>{
                  'kind': 'posted',
                  'posting_group_id': 'grp_0',
                  'journal_entry_id': 'jrn_0',
                  'sealed_entry_count': 2,
                  'posted_revision': 3,
                },
              },
              <String, Object?>{
                'txId': _txId(1),
                'draftId': 'doc_1',
                'expectedRevision': 1,
                'accountCode': '60.01',
                'attemptKey': 'att_1',
                'postingDate': '2026-11-30',
                'amountMinor': '10000',
                'currency': 'RUB',
                'isCredit': false,
                'outcome': <String, Object?>{
                  'kind': 'period_closed',
                  'period': '2026-11',
                  'code': 'aifina.ledger.period_closed',
                  'detail': 'Closed period',
                },
              },
            ],
            'postedGroupCount': 1,
            'refusedCount': 1,
            'openCount': 0,
            'postedByCurrency': <String, Object?>{},
            'paymentOrdersCreated': 0,
            'replayed': false,
          },
        };
      },
    );

    final rec = await source.readBatchStatus(orgId: _orgA, intentKey: 'bat_http_1');
    expect(recorded.last['method'], 'GET');
    expect(recorded.last['path'], '/api/v1/bank/statements/posting-batches/bat_http_1');
    expect(rec.rows[0].outcome.kind, BatchRowOutcomeKind.posted);
    expect(rec.rows[0].outcome.postingGroupId, 'grp_0');
    expect(rec.rows[0].outcome.sealedEntryCount, 2);
    expect(rec.rows[1].outcome.kind, BatchRowOutcomeKind.periodClosed);
    expect(rec.rows[1].outcome.period, '2026-11');
    expect(rec.paymentOrdersCreated, 0);

    await source.postConfirmedBatch(
      orgId: _orgA,
      intentKey: 'bat_http_1',
      queueIntentKey: 'q_1',
      confirmedItems: [rec.rows[0].toConfirmedItem()],
      confirmedDigest: 'sha256:d1',
      postingEnabled: true,
      postedAtMs: 1766300000600,
    );
    expect(recorded.last['method'], 'POST');
    expect(recorded.last['path'], '/api/v1/bank/statements/posting-batches');
    expect(recorded.last['idempotencyKey'], 'bat_http_1');
  });

  test('Z145/Z146/Z147: read-only reopen, approver denied, 12->46+1->47 recovery, digest mismatch, revoke & rollback',
      () async {
    final c = BatchPostingController()
      ..bindContext(
        orgId: _orgA,
        role: 'accountant',
        policyEpoch: 7,
        canPostForRole: false,
        postingEnabled: true,
      );
    final src = _FakeBatchSource();

    // Without doc.primary.post, approver cannot post (0 writes).
    await c.postConfirmedBatch(
      src,
      queueIntentKey: 'q_z145',
      confirmedItems: const [],
      confirmedDigest: 'sha256:batch47',
      intentKey: 'bat_denied',
    );
    expect(c.errorCode, 'aifina.auth.forbidden');
    expect(src.postCalls, 0);

    // Chief accountant with doc.primary.post posts -> network drop after 12 rows.
    c.bindContext(
      orgId: _orgA,
      role: 'chief_accountant',
      policyEpoch: 7,
      canPostForRole: true,
      postingEnabled: true,
    );
    var postAttempt = 0;
    src.onPost = (key, digest, priorKey) async {
      postAttempt++;
      if (postAttempt == 1) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:net',
          code: 'aifina.network.timeout',
          status: 503,
          title: 'Timeout',
          detail: 'connection lost after 12 groups',
          retryable: true,
        );
      }
      if (postAttempt == 2) {
        return _build47Batch(intentKey: key, postedCount: 46, closeLastPeriod: true);
      }
      return _build47Batch(
        intentKey: key,
        postedCount: 47,
        closeLastPeriod: false,
        priorBatchIntentKey: priorKey,
      );
    };

    await c.postConfirmedBatch(
      src,
      queueIntentKey: 'q_z145',
      confirmedItems: const [],
      confirmedDigest: 'sha256:batch47',
      intentKey: 'bat_z146',
    );
    expect(c.pendingUnknownOutcome, isTrue);
    expect(c.pendingBatchIntentKey, 'bat_z146');

    // Read-only history lookup distinguishes 12 accepted vs remaining open (NEVER posts).
    src.onRead = (key) async => _build47Batch(
          intentKey: key,
          postedCount: 12,
          closeLastPeriod: false,
          stoppedReason: 'connection_lost',
        );
    final postsBeforeRead = src.postCalls;
    await c.readHistory(src, intentKey: 'bat_z146');
    expect(src.postCalls, postsBeforeRead);
    expect(c.historyReadOnlyLoaded, isTrue);
    expect(c.batchRecord!.postedGroupCount, 12);
    expect(c.batchRecord!.openCount, 35);

    // Filter unaccepted shows exactly 35 remaining rows.
    c.setFilter(BatchRowFilter.unaccepted);
    expect(c.filteredRows.length, 35);

    // Refuse transferring consent to a different list digest.
    await c.postConfirmedBatch(
      src,
      queueIntentKey: 'q_z145',
      confirmedItems: const [],
      confirmedDigest: 'sha256:DIFFERENT_LIST',
      intentKey: 'bat_mismatch',
    );
    expect(c.consentMismatchRejected, isTrue);
    expect(c.errorCode, 'aifina.bank.digest_mismatch');

    // Resume open rows -> 46 posted and 1 period_closed refusal, 0 payment orders.
    await c.postConfirmedBatch(
      src,
      queueIntentKey: 'q_z145',
      confirmedItems: const [],
      confirmedDigest: 'sha256:batch47',
    );
    expect(c.batchRecord!.postedGroupCount, 46);
    expect(c.batchRecord!.refusedCount, 1);
    expect(c.batchRecord!.paymentOrdersCreated, 0);
    expect(c.batchRecord!.lastRefusalReason, contains('2026-11'));

    // After authorized correction, new batch referencing priorBatchIntentKey posts all 47.
    await c.postConfirmedBatch(
      src,
      queueIntentKey: 'q_z145',
      confirmedItems: const [],
      confirmedDigest: 'sha256:batch47',
      priorBatchIntentKey: 'bat_z146',
      intentKey: 'bat_z146_corr',
    );
    expect(c.batchRecord!.postedGroupCount, 47);
    expect(c.batchRecord!.refusedCount, 0);
    expect(c.batchRecord!.priorBatchIntentKey, 'bat_z146');

    // Rollback: disable batch command while keeping links to posted groups readable.
    c.bindContext(
      orgId: _orgA,
      role: 'chief_accountant',
      policyEpoch: 7,
      canPostForRole: true,
      postingEnabled: false,
    );
    expect(c.canExecuteBatchPost, isFalse);
    await c.postConfirmedBatch(
      src,
      queueIntentKey: 'q_z145',
      confirmedItems: const [],
      confirmedDigest: 'sha256:batch47',
    );
    expect(c.errorCode, 'aifina.bank.posting_batch_disabled');
    expect(c.batchRecord!.postedGroupCount, 47);

    // Z147: 403 revocation hides foreign state; org switch clears attempt keys.
    src.onRead = (key) async => throw const ProblemDetails(
          type: 'urn:aifina:problem:auth',
          code: 'aifina.auth.permission_revoked',
          status: 403,
          title: 'Forbidden',
          detail: 'Revoked',
          traceId: 'req_b57_403',
        );
    await c.readHistory(src, intentKey: 'bat_z146_corr');
    expect(c.accessDenied, isTrue);
    expect(c.batchRecord, isNull);
    expect(c.contactHint, contains('req_b57_403'));

    c.bindContext(
      orgId: _orgB,
      role: 'chief_accountant',
      policyEpoch: 8,
      canPostForRole: true,
      postingEnabled: true,
    );
    expect(c.lastBatchIntentKey, isEmpty);
  });

  testWidgets('B57a UI handles rollback, group navigation, unaccepted filter, narrow back focus, and 1366px',
      (tester) async {
    final c = BatchPostingController()
      ..bindContext(
        orgId: _orgA,
        role: 'chief_accountant',
        policyEpoch: 7,
        canPostForRole: true,
        postingEnabled: false,
      )
      ..batchRecord = _build47Batch(intentKey: 'bat_ui', postedCount: 46, closeLastPeriod: true);
    final intentCtrl = TextEditingController(text: 'bat_ui');
    addTearDown(intentCtrl.dispose);
    final focusNodes = <String, FocusNode>{};
    FocusNode nodeFor(String id) => focusNodes.putIfAbsent(id, () => FocusNode(debugLabel: id));
    String? openedGroup;

    Widget buildView({required bool isWide}) => AfTheme(
          data: const AfThemeData(),
          child: WidgetsApp(
            color: const Color(0xFFFFFFFF),
            builder: (context, _) => SingleChildScrollView(
              child: StatefulBuilder(
                builder: (context, setState) => BatchPostingView(
                  controller: c,
                  isWide: isWide,
                  rowFocusFor: nodeFor,
                  intentController: intentCtrl,
                  onReadHistory: (_) {},
                  onPostBatch: () {},
                  onFilterChanged: (f) => c.setFilter(f, onChanged: () => setState(() {})),
                  onSelectRow: (id) => c.focusRow(id, onChanged: () => setState(() {})),
                  onCloseDetail: () {
                    final prev = c.focusedTxId;
                    c.clearFocus(onChanged: () => setState(() {}));
                    if (prev.isNotEmpty) {
                      WidgetsBinding.instance.addPostFrameCallback((_) => nodeFor(prev).requestFocus());
                    }
                  },
                  onOpenPostingGroup: (g) => openedGroup = g,
                ),
              ),
            ),
          ),
        );

    // Narrow screen: rollback banner shown, execute button disabled, sequential detail + focus restore.
    tester.view.physicalSize = const Size(420, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(buildView(isWide: false));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('batch_posting_rollback_banner')), findsOneWidget);
    await tester.tap(find.byKey(ValueKey('batch_posting_group_${_txId(0)}')));
    expect(openedGroup, 'grp_0');

    await tester.ensureVisible(find.byKey(ValueKey('batch_posting_open_${_txId(0)}')));
    await tester.tap(find.byKey(ValueKey('batch_posting_open_${_txId(0)}')));
    await tester.pumpAndSettle();
    expect(find.byKey(ValueKey('batch_posting_detail_${_txId(0)}')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('batch_posting_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(ValueKey('batch_posting_detail_${_txId(0)}')), findsNothing);
    expect(nodeFor(_txId(0)).hasFocus, isTrue);

    // Wide 1366px: switch to unaccepted filter -> shows only row 46 (period_closed).
    tester.view.physicalSize = const Size(1366, 900);
    await tester.pumpWidget(buildView(isWide: true));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('batch_posting_filter_unaccepted')));
    await tester.pumpAndSettle();
    expect(find.byKey(ValueKey('batch_posting_row_${_txId(46)}')), findsOneWidget);
    expect(find.byKey(ValueKey('batch_posting_row_${_txId(0)}')), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();

    for (final n in focusNodes.values) {
      n.dispose();
    }
  });
}
