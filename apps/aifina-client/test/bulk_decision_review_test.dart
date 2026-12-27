/// Targeted tests for B56a bulk statement decision review, drift gating,
/// acceptance recovery, posting-queue handoff, narrow back focus, and
/// live HTTP contract parity with `bank_statements.rs`.
library;

import 'package:aifina_client/src/bank/bank_history_models.dart';
import 'package:aifina_client/src/bank/bank_statement_import_models.dart';
import 'package:aifina_client/src/bank/bulk_decision_controller.dart';
import 'package:aifina_client/src/bank/bulk_decision_view.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _connId = 'pay_01J00000000000000000000009';
const _accId = 'bnk_01J00000000000000000000001';
const _reviewId = 'pay_01J00000000000000000000050';

String _txId(int i) => 'btx_01J0000000000000000000${i.toString().padLeft(2, '0')}';

List<BulkRowProposal> _build50Proposals({int driftedIndex = -1, String driftedArticle = '60.02'}) {
  return List<BulkRowProposal>.generate(50, (i) {
    if (i >= 47) {
      return BulkRowProposal(
        txId: _txId(i),
        rowVersion: 1,
        ambiguous: true,
        exclusionReason: 'ambiguous_suggestion',
        currencyCode: 'RUB',
      );
    }
    return BulkRowProposal(
      txId: _txId(i),
      rowVersion: i == driftedIndex ? 2 : 1,
      proposedArticle: i == driftedIndex ? driftedArticle : '60.01',
      suggestionKey: 'sug_$i',
      currencyCode: 'RUB',
    );
  });
}

SelectionReviewSnapshot _build50Snapshot({String orgId = _orgA, int policyEpoch = 7}) {
  final cands = List<SnapshotCandidate>.generate(
    47,
    (i) => SnapshotCandidate(
      txId: _txId(i),
      bookingDate: '2026-12-21',
      rowVersion: 1,
      suggestionKey: 'sug_$i',
      proposedArticle: '60.01',
      amountMinor: '10000',
      currency: 'RUB',
      isCredit: false,
      econFpSha256: 'fp_$i',
    ),
  );
  final excls = List<SnapshotExclusion>.generate(
    3,
    (j) => SnapshotExclusion(
      txId: _txId(47 + j),
      bookingDate: '2026-12-21',
      rowVersion: 1,
      reason: 'ambiguous_suggestion',
      amountMinor: '10000',
      currency: 'RUB',
      isCredit: false,
    ),
  );
  return SelectionReviewSnapshot(
    version: 1,
    reviewId: _reviewId,
    intentKey: 'rev_s50',
    snapshotDigest: 'sha256:snap50',
    orgId: orgId,
    connectionId: _connId,
    accountId: _accId,
    periodStart: '2026-12-21',
    periodEnd: '2026-12-21',
    criterion: 'unambiguous_rule_suggestion',
    actorId: 'act_01J00000000000000000000001',
    roleId: 'accountant',
    policyEpoch: policyEpoch,
    createdAtMs: 1766300000000,
    candidates: cands,
    exclusions: excls,
    candidatesByCurrency: const {
      'RUB': CurrencyBucketTotals(currency: 'RUB', count: 47, outflowMinor: '470000', inflowMinor: '0'),
    },
    exclusionsByCurrency: const {
      'RUB': CurrencyBucketTotals(currency: 'RUB', count: 3, outflowMinor: '30000', inflowMinor: '0'),
    },
    totalByCurrency: const {
      'RUB': CurrencyBucketTotals(currency: 'RUB', count: 50, outflowMinor: '500000', inflowMinor: '0'),
    },
    replayed: false,
  );
}

final class _FakeBulkSource implements BulkDecisionDataSource {
  SelectionReviewSnapshot snapshot = _build50Snapshot();
  ReviewComparisonReport? nextComparison;
  Future<SelectionReviewSnapshot> Function({
    required String criterion,
    required List<BulkRowProposal> proposals,
  })? onCreateReview;
  Future<SelectionAcceptRecord> Function(String intentKey, List<String>? selectedTxIds)? onAccept;
  Future<SelectionAcceptRecord> Function(String intentKey)? onReadAccept;
  Future<PostingQueueRecord> Function(String intentKey, List<String> acceptKeys, Map<String, String>? expectedDraftIds)?
      onEnqueue;
  Future<PostingQueueRecord> Function(String intentKey)? onReadQueue;

  final List<String> calls = <String>[];

  @override
  Future<SelectionReviewSnapshot> createReview({
    required String orgId,
    required String connectionId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    required String criterion,
    required String intentKey,
    required List<BulkRowProposal> proposals,
    required int createdAtMs,
  }) async {
    calls.add('create:$intentKey');
    if (onCreateReview != null) {
      return onCreateReview!(criterion: criterion, proposals: proposals);
    }
    return snapshot;
  }

  @override
  Future<ReviewComparisonReport> compareReview({
    required String orgId,
    required String reviewId,
    required List<BulkRowProposal> currentProposals,
  }) async {
    calls.add('compare:$reviewId');
    return nextComparison!;
  }

  @override
  Future<SelectionAcceptRecord> acceptSelection({
    required String orgId,
    required String reviewId,
    required String expectedSnapshotDigest,
    required String intentKey,
    List<String>? selectedTxIds,
    required List<BulkRowProposal> currentProposals,
    bool? batchEnabled,
    required int decidedAtMs,
  }) async {
    calls.add('accept:$intentKey:${selectedTxIds?.length ?? -1}');
    return onAccept!(intentKey, selectedTxIds);
  }

  @override
  Future<SelectionAcceptRecord> readAcceptStatus({
    required String orgId,
    required String intentKey,
  }) async {
    calls.add('readAccept:$intentKey');
    return onReadAccept!(intentKey);
  }

  @override
  Future<PostingQueueRecord> enqueuePostingQueue({
    required String orgId,
    required String intentKey,
    required List<String> acceptIntentKeys,
    List<String>? selectedTxIds,
    Map<String, String>? expectedDraftIds,
    bool? queueEnabled,
    required int queuedAtMs,
  }) async {
    calls.add('enqueue:$intentKey:${acceptIntentKeys.join(",")}');
    return onEnqueue!(intentKey, acceptIntentKeys, expectedDraftIds);
  }

  @override
  Future<PostingQueueRecord> readPostingQueueStatus({
    required String orgId,
    required String intentKey,
  }) async {
    calls.add('readQueue:$intentKey');
    return onReadQueue!(intentKey);
  }
}

void main() {
  test('HttpBulkDecisionDataSource sends live routes, Idempotency-Key, and parses backend contracts', () async {
    final recorded = <Map<String, Object?>>[];
    final source = HttpBulkDecisionDataSource(
      send: (method, path, {body, idempotencyKey, clientVersion}) async {
        recorded.add({
          'method': method,
          'path': path,
          'body': body,
          'idempotencyKey': idempotencyKey,
        });
        if (path == '/api/v1/bank/statements/selection-reviews' && method == 'POST') {
          return <String, Object?>{
            'data': <String, Object?>{
              'version': 1,
              'reviewId': _reviewId,
              'intentKey': 'rev_http_1',
              'snapshotDigest': 'sha256:abc',
              'orgId': _orgA,
              'connectionId': _connId,
              'accountId': _accId,
              'period': <String, Object?>{'start': '2026-12-21', 'end': '2026-12-21'},
              'criterion': 'unambiguous_rule_suggestion',
              'actorId': 'act_1',
              'roleId': 'accountant',
              'policyEpoch': 7,
              'createdAtMs': 1766300000000,
              'candidates': <Object?>[
                <String, Object?>{
                  'txId': _txId(0),
                  'bookingDate': '2026-12-21',
                  'rowVersion': 1,
                  'suggestionKey': 'sug_0',
                  'proposedArticle': '60.01',
                  'amountMinor': '10000',
                  'currency': 'RUB',
                  'isCredit': false,
                  'econFpSha256': 'fp_0',
                },
              ],
              'exclusions': <Object?>[],
              'candidatesByCurrency': <String, Object?>{
                'RUB': <String, Object?>{'currency': 'RUB', 'count': 1, 'outflowMinor': '10000', 'inflowMinor': '0'},
              },
              'exclusionsByCurrency': <String, Object?>{},
              'totalByCurrency': <String, Object?>{
                'RUB': <String, Object?>{'currency': 'RUB', 'count': 1, 'outflowMinor': '10000', 'inflowMinor': '0'},
              },
              'replayed': false,
            },
          };
        }
        if (path.endsWith('/compare') && method == 'POST') {
          return <String, Object?>{
            'data': <String, Object?>{
              'reviewId': _reviewId,
              'snapshotDigest': 'sha256:abc',
              'snapshotDigestMatches': false,
              'orderChangedOnly': false,
              'autoExpanded': false,
              'unchanged': <Object?>[],
              'drifted': <Object?>[
                <String, Object?>{
                  'txId': _txId(0),
                  'reason': 'article_changed',
                  'snapshotRowVersion': 1,
                  'currentRowVersion': 2,
                  'snapshotArticle': '60.01',
                  'currentArticle': '60.02',
                  'snapshotSuggestionKey': 'sug_0',
                  'currentSuggestionKey': 'sug_0',
                  'amountMinor': '10000',
                  'currency': 'RUB',
                  'isCredit': false,
                },
              ],
              'originalExclusions': <Object?>[],
              'newUnreviewedTxIds': <Object?>[],
              'unchangedByCurrency': <String, Object?>{},
              'driftedByCurrency': <String, Object?>{},
              'exclusionsByCurrency': <String, Object?>{},
            },
          };
        }
        if (path == '/api/v1/bank/statements/selection-accepts' && method == 'POST') {
          return <String, Object?>{
            'data': <String, Object?>{
              'version': 1,
              'orgId': _orgA,
              'connectionId': _connId,
              'reviewId': _reviewId,
              'snapshotDigest': 'sha256:abc',
              'intentKey': 'acc_http_1',
              'actorId': 'act_1',
              'roleId': 'accountant',
              'policyEpoch': 7,
              'lastConfirmedVersion': 1,
              'decidedAtMs': 1766300000100,
              'stoppedReason': null,
              'items': <Object?>[],
              'acceptedCount': 0,
              'staleCount': 1,
              'notStartedCount': 0,
              'acceptedByCurrency': <String, Object?>{},
              'staleByCurrency': <String, Object?>{},
              'notStartedByCurrency': <String, Object?>{},
              'originalExclusions': <Object?>[],
              'exclusionsByCurrency': <String, Object?>{},
              'replayed': false,
            },
          };
        }
        return <String, Object?>{
          'data': <String, Object?>{
            'version': 1,
            'orgId': _orgA,
            'connectionId': _connId,
            'intentKey': 'q_http_1',
            'acceptIntentKeys': <Object?>['acc_http_1'],
            'actorId': 'act_1',
            'roleId': 'accountant',
            'policyEpoch': 7,
            'lastConfirmedVersion': 2,
            'queuedAtMs': 1766300000200,
            'stoppedReason': null,
            'items': <Object?>[
              <String, Object?>{
                'itemLinkKey': 'q_http_1:${_txId(0)}',
                'txId': _txId(0),
                'sourceAcceptIntentKey': 'acc_http_1',
                'sourceReviewId': _reviewId,
                'status': 'linked',
                'reason': null,
                'draftId': 'doc_01J00000000000000000000001',
                'documentRevision': 1,
                'documentStatus': 'DRAFT',
                'journalEntryId': null,
                'acceptedArticle': '60.01',
                'draftAccountCode': '60.01',
                'amountMinor': '10000',
                'currency': 'RUB',
                'isCredit': false,
              },
            ],
            'linkedCount': 1,
            'openCount': 0,
            'linkedByCurrency': <String, Object?>{},
            'openByCurrency': <String, Object?>{},
            'openExclusions': <Object?>[],
            'exclusionsByCurrency': <String, Object?>{},
            'journalGroupsCreated': 0,
            'replayed': false,
          },
        };
      },
    );

    final snap = await source.createReview(
      orgId: _orgA,
      connectionId: _connId,
      accountId: _accId,
      periodStart: '2026-12-21',
      periodEnd: '2026-12-21',
      criterion: 'unambiguous_rule_suggestion',
      intentKey: 'rev_http_1',
      proposals: const [],
      createdAtMs: 1766300000000,
    );
    expect(snap.reviewId, _reviewId);
    expect(recorded.last['idempotencyKey'], 'rev_http_1');

    final cmp = await source.compareReview(
      orgId: _orgA,
      reviewId: _reviewId,
      currentProposals: const [],
    );
    expect(cmp.snapshotDigestMatches, isFalse);
    expect(cmp.drifted.single.reason, 'article_changed');
    expect(recorded.last['path'], '/api/v1/bank/statements/selection-reviews/$_reviewId/compare');

    final acc = await source.acceptSelection(
      orgId: _orgA,
      reviewId: _reviewId,
      expectedSnapshotDigest: 'sha256:abc',
      intentKey: 'acc_http_1',
      currentProposals: const [],
      decidedAtMs: 1766300000100,
    );
    expect(acc.staleCount, 1);

    final q = await source.enqueuePostingQueue(
      orgId: _orgA,
      intentKey: 'q_http_1',
      acceptIntentKeys: const ['acc_http_1'],
      queuedAtMs: 1766300000200,
    );
    expect(q.linkedCount, 1);
    expect(q.journalGroupsCreated, 0);
    expect(q.items.single.status, PostingQueueItemStatus.linked);
    expect(recorded.last['path'], '/api/v1/bank/statements/posting-queues');
  });

  test('Z144, Z145, Z147: toggle recalc, drift gate, history restore, queue resume, revoke & tamper', () async {
    final c = BulkDecisionController()
      ..bindContext(
        orgId: _orgA,
        role: 'accountant',
        policyEpoch: 7,
        canDecideForRole: true,
        canQueueForRole: true,
      );
    final src = _FakeBulkSource();
    await c.createReview(
      src,
      connectionId: _connId,
      accountId: _accId,
      periodStart: '2026-12-21',
      periodEnd: '2026-12-21',
      criterion: 'unambiguous_rule_suggestion',
      proposals: _build50Proposals(),
      intentKey: 'rev_s50',
    );
    expect(c.selectedTxIds.length, 47);
    expect(c.selectedTotalsByCurrency['RUB']!.outflowMinor, '470000');
    expect(c.excludedTotalsByCurrency['RUB']!.outflowMinor, '30000');

    // Toggle one off -> recalc -> toggle back.
    c.toggleCandidate(_txId(0));
    expect(c.selectedTxIds.length, 46);
    expect(c.selectedTotalsByCurrency['RUB']!.outflowMinor, '460000');
    c.toggleCandidate(_txId(0));
    expect(c.selectedTxIds.length, 47);
    expect(c.selectedTotalsByCurrency['RUB']!.outflowMinor, '470000');

    // Simulate article change on row 46 in another session.
    final snap = src.snapshot;
    src.nextComparison = ReviewComparisonReport(
      reviewId: snap.reviewId,
      snapshotDigest: snap.snapshotDigest,
      snapshotDigestMatches: false,
      orderChangedOnly: false,
      autoExpanded: false,
      unchanged: snap.candidates.sublist(0, 46),
      drifted: [
        DriftedCandidate(
          txId: _txId(46),
          reason: 'article_changed',
          snapshotRowVersion: 1,
          currentRowVersion: 2,
          snapshotArticle: '60.01',
          currentArticle: '60.02',
          snapshotSuggestionKey: 'sug_46',
          currentSuggestionKey: 'sug_46',
          amountMinor: '10000',
          currency: 'RUB',
          isCredit: false,
        ),
      ],
      originalExclusions: snap.exclusions,
      newUnreviewedTxIds: const [],
      unchangedByCurrency: const {
        'RUB': CurrencyBucketTotals(currency: 'RUB', count: 46, outflowMinor: '460000', inflowMinor: '0'),
      },
      driftedByCurrency: const {
        'RUB': CurrencyBucketTotals(currency: 'RUB', count: 1, outflowMinor: '10000', inflowMinor: '0'),
      },
      exclusionsByCurrency: snap.exclusionsByCurrency,
    );
    await c.compareCurrent(src, overrideProposals: _build50Proposals(driftedIndex: 46));
    expect(c.driftBlocksConfirmation, isTrue);
    expect(c.canSubmitConfirmation, isFalse);

    // Old confirmation is blocked before explicit re-selection.
    await c.confirmSelection(src, intentKey: 'acc_blocked');
    expect(c.errorCode, 'aifina.bank.stale_confirmation_blocked');

    // Explicitly re-select unchanged 46 rows and confirm.
    c.explicitlyReselectUnchanged();
    expect(c.selectedTxIds.length, 46);
    expect(c.selectedTotalsByCurrency['RUB']!.outflowMinor, '460000');

    src.onAccept = (key, selected) async => SelectionAcceptRecord(
          version: 1,
          orgId: _orgA,
          connectionId: _connId,
          reviewId: _reviewId,
          snapshotDigest: 'sha256:snap50',
          intentKey: key,
          actorId: 'act_1',
          roleId: 'accountant',
          policyEpoch: 7,
          lastConfirmedVersion: 1,
          decidedAtMs: 1766300000100,
          items: [
            for (final id in selected ?? const <String>[])
              SelectionItemDecision(
                itemResultKey: '$key:$id',
                txId: id,
                outcome: SelectionRowOutcome.accepted,
                snapshotRowVersion: 1,
                snapshotArticle: '60.01',
                suggestionKey: 'sug',
                amountMinor: '10000',
                currency: 'RUB',
                isCredit: false,
              ),
          ],
          acceptedCount: selected?.length ?? 0,
          staleCount: 1,
          notStartedCount: 0,
          acceptedByCurrency: const {
            'RUB': CurrencyBucketTotals(currency: 'RUB', count: 46, outflowMinor: '460000', inflowMinor: '0'),
          },
          staleByCurrency: const {
            'RUB': CurrencyBucketTotals(currency: 'RUB', count: 1, outflowMinor: '10000', inflowMinor: '0'),
          },
          notStartedByCurrency: const {},
          originalExclusions: snap.exclusions,
          exclusionsByCurrency: snap.exclusionsByCurrency,
          replayed: false,
        );
    await c.confirmSelection(src, intentKey: 'acc_46');
    expect(c.acceptRecord!.acceptedCount, 46);
    expect(c.acceptRecord!.staleCount, 1);
    expect(c.acceptedTxIdsAccumulated.length, 46);

    // Z145: restore read-only, accept drifted row separately, queue with mid-batch drop then resume.
    src.onReadAccept = (key) async => c.acceptRecord!;
    await c.restoreAcceptFromHistory(src, intentKey: 'acc_46');
    expect(c.historyRestoredReadOnly, isTrue);

    c.acceptIntentKeysHistory.add('acc_47th');
    var queueAttempt = 0;
    src.onEnqueue = (key, acceptKeys, expectedDraftIds) async {
      queueAttempt++;
      if (queueAttempt == 1) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:net',
          code: 'aifina.network.timeout',
          status: 503,
          title: 'Timeout',
          detail: 'connection reset after 12 drafts',
          retryable: true,
        );
      }
      if (expectedDraftIds != null && expectedDraftIds[_txId(0)] == 'doc_TAMPERED') {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:bank:conflict',
          code: 'aifina.bank.document_link_conflict',
          status: 409,
          title: 'Conflict',
          detail: 'Requested document key does not match linked draft',
        );
      }
      return PostingQueueRecord(
        version: 1,
        orgId: _orgA,
        connectionId: _connId,
        intentKey: key,
        acceptIntentKeys: acceptKeys,
        actorId: 'act_1',
        roleId: 'accountant',
        policyEpoch: 7,
        lastConfirmedVersion: 47,
        queuedAtMs: 1766300000200,
        items: List<PostingQueueItem>.generate(
          47,
          (i) => PostingQueueItem(
            itemLinkKey: '$key:${_txId(i)}',
            txId: _txId(i),
            sourceAcceptIntentKey: i == 46 ? 'acc_47th' : 'acc_46',
            sourceReviewId: _reviewId,
            status: PostingQueueItemStatus.linked,
            draftId: 'doc_01J0000000000000000000${i.toString().padLeft(2, '0')}',
            documentRevision: 1,
            documentStatus: 'DRAFT',
            acceptedArticle: '60.01',
            amountMinor: '10000',
            currency: 'RUB',
            isCredit: false,
          ),
        ),
        linkedCount: 47,
        openCount: 0,
        linkedByCurrency: const {
          'RUB': CurrencyBucketTotals(currency: 'RUB', count: 47, outflowMinor: '470000', inflowMinor: '0'),
        },
        openByCurrency: const {},
        openExclusions: snap.exclusions,
        exclusionsByCurrency: snap.exclusionsByCurrency,
        journalGroupsCreated: 0,
        replayed: false,
      );
    };

    await c.handoffToPostingQueue(src, intentKey: 'q_z145');
    expect(c.pendingQueueUnknownOutcome, isTrue);
    expect(c.pendingQueueIntentKey, 'q_z145');

    // Retry reuses the same key and completes all 47 drafts with 0 journal groups.
    await c.handoffToPostingQueue(src);
    expect(c.queueRecord!.linkedCount, 47);
    expect(c.queueRecord!.openExclusions.length, 3);
    expect(c.queueRecord!.journalGroupsCreated, 0);
    expect(c.pendingQueueUnknownOutcome, isFalse);

    // Z147: tampered document key rejected with 409.
    await c.handoffToPostingQueue(
      src,
      intentKey: 'q_z145',
      expectedDraftIds: {_txId(0): 'doc_TAMPERED'},
    );
    expect(c.tamperRejected, isTrue);
    expect(c.errorCode, 'aifina.bank.document_link_conflict');

    // Z147: mid-batch role revocation (403) scrubs foreign selection and keeps attempt key.
    src.onReadQueue = (key) async => throw const ProblemDetails(
          type: 'urn:aifina:problem:auth',
          code: 'aifina.auth.permission_revoked',
          status: 403,
          title: 'Forbidden',
          detail: 'Role revoked',
          traceId: 'req_403_z147',
        );
    await c.rereadPostingQueue(src, intentKey: 'q_z145');
    expect(c.accessDenied, isTrue);
    expect(c.snapshot, isNull);
    expect(c.queueRecord, isNull);
    expect(c.pendingQueueIntentKey, 'q_z145');
    expect(c.contactHint, contains('req_403_z147'));

    // Switching organization clears foreign attempt keys completely.
    c.bindContext(
      orgId: _orgB,
      role: 'accountant',
      policyEpoch: 8,
      canDecideForRole: true,
      canQueueForRole: true,
    );
    expect(c.pendingQueueIntentKey, isEmpty);
    expect(c.acceptIntentKeysHistory, isEmpty);
  });

  testWidgets('B56a UI gates queue handoff by separate right, handles narrow back focus, and works at 1366px',
      (tester) async {
    final c = BulkDecisionController()
      ..bindContext(
        orgId: _orgA,
        role: 'accountant',
        policyEpoch: 7,
        canDecideForRole: true,
        canQueueForRole: false,
      )
      ..snapshot = _build50Snapshot();
    c.selectedTxIds.addAll(c.snapshot!.candidates.map((e) => e.txId));
    final focusNodes = <String, FocusNode>{};
    FocusNode nodeFor(String id) => focusNodes.putIfAbsent(id, () => FocusNode(debugLabel: id));

    Widget buildView({required bool isWide}) => AfTheme(
          data: const AfThemeData(),
          child: WidgetsApp(
            color: const Color(0xFFFFFFFF),
            builder: (context, _) => SingleChildScrollView(
              child: StatefulBuilder(
                builder: (context, setState) => BulkDecisionView(
                controller: c,
                isWide: isWide,
                rowFocusFor: nodeFor,
                onToggleRow: (id) => c.toggleCandidate(id, onChanged: () => setState(() {})),
                onSelectRow: (id) => c.focusRow(id, onChanged: () => setState(() {})),
                onCloseDetail: () {
                  final prev = c.focusedTxId;
                  c.clearFocus(onChanged: () => setState(() {}));
                  if (prev.isNotEmpty) {
                    WidgetsBinding.instance.addPostFrameCallback((_) => nodeFor(prev).requestFocus());
                  }
                },
                onSwitchView: (v) => c.setSubView(v, onChanged: () => setState(() {})),
                onCompare: () {},
                onReselectUnchanged: () => c.explicitlyReselectUnchanged(onChanged: () => setState(() {})),
                onConfirm: () {},
                onHandoffQueue: () {},
                onRereadQueue: (_) {},
                  onRestoreAccept: (_) {},
                ),
              ),
            ),
          ),
        );

    // Narrow screen: queue handoff button is hidden without separate right.
    tester.view.physicalSize = const Size(420, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(buildView(isWide: false));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('bulk_decision_handoff_queue_btn')), findsNothing);
    expect(find.byKey(const ValueKey('bulk_decision_consequences_banner')), findsOneWidget);

    // Open detail sequentially on narrow screen and return via back button -> restores FocusNode.
    await tester.ensureVisible(find.byKey(ValueKey('bulk_decision_open_${_txId(0)}')));
    await tester.tap(find.byKey(ValueKey('bulk_decision_open_${_txId(0)}')));
    await tester.pumpAndSettle();
    expect(find.byKey(ValueKey('bulk_decision_detail_${_txId(0)}')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('bulk_decision_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(ValueKey('bulk_decision_detail_${_txId(0)}')), findsNothing);
    expect(nodeFor(_txId(0)).hasFocus, isTrue);

    // Wide 1366px: keyboard toggle and side-by-side detail panel.
    tester.view.physicalSize = const Size(1366, 900);
    c.bindContext(
      orgId: _orgA,
      role: 'accountant',
      policyEpoch: 7,
      canDecideForRole: true,
      canQueueForRole: true,
    );
    await tester.pumpWidget(buildView(isWide: true));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('bulk_decision_handoff_queue_btn')), findsOneWidget);

    // Focus toggle button and activate via real keyboard Enter / Space event.
    final toggleBtn = find.byKey(ValueKey('bulk_decision_toggle_${_txId(0)}'));
    await tester.ensureVisible(toggleBtn);
    await tester.pumpAndSettle();
    final toggleText = find.descendant(of: toggleBtn, matching: find.byType(Text)).first;
    final btnFocus = Focus.of(tester.element(toggleText));
    btnFocus.requestFocus();
    await tester.pumpAndSettle();
    expect(btnFocus.hasFocus, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    if (c.selectedTxIds.length == 47) {
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pumpAndSettle();
    }
    expect(c.selectedTxIds.length, 46);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();

    for (final n in focusNodes.values) {
      n.dispose();
    }
  });

  testWidgets(
      'B56a shell flow: Выписки -> Предложения calls createReview without manual snapshot injection',
      (tester) async {
    tester.view.physicalSize = const Size(1366, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final transport = _BulkShellTransport();
    final importSrc = _BulkShellImportSource();
    final historySrc = _BulkShellHistorySource();
    final bulkSrc = _FakeBulkSource();
    int createCalls = 0;
    int lastProposalCount = 0;
    String lastCriterion = '';
    int acceptCalls = 0;
    int queueCalls = 0;

    bulkSrc.onCreateReview = ({
      required String criterion,
      required List<BulkRowProposal> proposals,
    }) async {
      createCalls++;
      lastProposalCount = proposals.length;
      lastCriterion = criterion;
      return _build50Snapshot();
    };
    final snap50 = _build50Snapshot();
    bulkSrc.nextComparison = ReviewComparisonReport(
      reviewId: snap50.reviewId,
      snapshotDigest: snap50.snapshotDigest,
      snapshotDigestMatches: false,
      orderChangedOnly: false,
      autoExpanded: false,
      unchanged: snap50.candidates.where((e) => e.txId != _txId(5)).toList(growable: false),
      drifted: <DriftedCandidate>[
        DriftedCandidate(
          txId: _txId(5),
          reason: 'article_changed',
          snapshotRowVersion: 1,
          currentRowVersion: 2,
          snapshotArticle: '60.01',
          currentArticle: '60.02',
          snapshotSuggestionKey: 'sug_5',
          currentSuggestionKey: 'sug_5',
          amountMinor: '10000',
          currency: 'RUB',
          isCredit: false,
        ),
      ],
      originalExclusions: snap50.exclusions,
      newUnreviewedTxIds: const <String>[],
      unchangedByCurrency: const <String, CurrencyBucketTotals>{},
      driftedByCurrency: const <String, CurrencyBucketTotals>{},
      exclusionsByCurrency: const <String, CurrencyBucketTotals>{},
    );
    bulkSrc.onAccept = (intentKey, selectedTxIds) async {
      acceptCalls++;
      final chosen = selectedTxIds ?? const <String>[];
      return SelectionAcceptRecord(
        version: 1,
        orgId: _orgA,
        connectionId: _connId,
        reviewId: snap50.reviewId,
        intentKey: intentKey,
        snapshotDigest: snap50.snapshotDigest,
        actorId: 'usr_acc_1',
        roleId: 'accountant',
        policyEpoch: 7,
        lastConfirmedVersion: 2,
        decidedAtMs: 1700000001000,
        items: chosen
            .map(
              (id) => SelectionItemDecision(
                itemResultKey: 'res_$id',
                txId: id,
                outcome: SelectionRowOutcome.accepted,
                snapshotRowVersion: 1,
                snapshotArticle: '60.01',
                suggestionKey: 'sug_$id',
                amountMinor: '10000',
                currency: 'RUB',
                isCredit: false,
              ),
            )
            .toList(growable: false),
        acceptedCount: chosen.length,
        staleCount: 1,
        notStartedCount: 0,
        acceptedByCurrency: <String, CurrencyBucketTotals>{
          'RUB': CurrencyBucketTotals(
            currency: 'RUB',
            count: chosen.length,
            outflowMinor: '${chosen.length * 10000}',
            inflowMinor: '0',
          ),
        },
        staleByCurrency: const <String, CurrencyBucketTotals>{},
        notStartedByCurrency: const <String, CurrencyBucketTotals>{},
        originalExclusions: snap50.exclusions,
        exclusionsByCurrency: const <String, CurrencyBucketTotals>{},
        replayed: false,
      );
    };
    bulkSrc.onEnqueue = (intentKey, acceptIntentKeys, expectedDraftIds) async {
      queueCalls++;
      return PostingQueueRecord(
        version: 1,
        orgId: _orgA,
        connectionId: _connId,
        intentKey: intentKey,
        acceptIntentKeys: acceptIntentKeys,
        actorId: 'usr_acc_1',
        roleId: 'accountant',
        policyEpoch: 7,
        lastConfirmedVersion: 3,
        queuedAtMs: 1700000002000,
        items: const <PostingQueueItem>[],
        linkedCount: 46,
        openCount: 0,
        linkedByCurrency: const <String, CurrencyBucketTotals>{},
        openByCurrency: const <String, CurrencyBucketTotals>{},
        openExclusions: snap50.exclusions,
        exclusionsByCurrency: const <String, CurrencyBucketTotals>{},
        journalGroupsCreated: 0,
        replayed: false,
      );
    };

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _orgA,
          initialSection: 'statements',
          bankStatementsSource: importSrc,
          bankHistorySource: historySrc,
          bulkDecisionSource: bulkSrc,
          account: const Text('Account'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Navigate to Выписки -> Предложения (triggers real createReview call via BulkDecisionDataSource).
    await tester.tap(find.byKey(const ValueKey('bank_mode_proposals_btn')));
    await tester.pumpAndSettle();

    expect(createCalls, 1);
    expect(lastProposalCount, 50);
    expect(lastCriterion, 'Однозначная статья');
    expect(find.byKey(const ValueKey('bulk_decision_empty_candidates')), findsNothing);
    expect(
      find.textContaining('Выбрано: 47'),
      findsOneWidget,
    );
    expect(
      find.textContaining('470000'),
      findsWidgets,
    );
    expect(
      find.textContaining('Вне отбора (исключения): 3'),
      findsOneWidget,
    );

    // Toggle one candidate off and back on, verifying recalculation.
    final toggle0 = find.byKey(ValueKey('bulk_decision_toggle_${_txId(0)}'));
    await tester.ensureVisible(toggle0);
    await tester.tap(toggle0);
    await tester.pumpAndSettle();
    expect(find.textContaining('Выбрано: 46'), findsOneWidget);
    await tester.tap(toggle0);
    await tester.pumpAndSettle();
    expect(find.textContaining('Выбрано: 47'), findsOneWidget);

    // Compare detects drift -> blocks old confirmation -> explicit re-select -> confirm 46 -> handoff queue.
    final compareBtn = find.byKey(const ValueKey('bulk_decision_compare_btn'));
    await tester.ensureVisible(compareBtn);
    await tester.tap(compareBtn);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('bulk_decision_drift_banner')), findsOneWidget);

    final reselectBtn = find.byKey(const ValueKey('bulk_decision_reselect_unchanged_btn'));
    await tester.ensureVisible(reselectBtn);
    await tester.pumpAndSettle();
    await tester.tap(reselectBtn);
    await tester.pumpAndSettle();
    expect(find.textContaining('Выбрано: 46'), findsOneWidget);

    final confirmBtn = find.byKey(const ValueKey('bulk_decision_confirm_btn'));
    await tester.ensureVisible(confirmBtn);
    await tester.pumpAndSettle();
    await tester.tap(confirmBtn);
    await tester.pumpAndSettle();
    expect(acceptCalls, 1);
    expect(find.byKey(const ValueKey('bulk_decision_accept_summary')), findsOneWidget);

    final handoffBtn = find.byKey(const ValueKey('bulk_decision_handoff_queue_btn'));
    await tester.ensureVisible(handoffBtn);
    await tester.pumpAndSettle();
    await tester.tap(handoffBtn);
    await tester.pumpAndSettle();
    expect(queueCalls, 1);
    expect(find.byKey(const ValueKey('bulk_decision_queue_summary')), findsOneWidget);
  });
}

final class _BulkShellTransport implements PersonaTransport {
  String activeRole = 'primary_accountant';

  @override
  Future<void> activate(String role) async {
    activeRole = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'Org Synthetic',
        'period': '2026-12-21',
        'active': <String, Object?>{
          'role': activeRole,
          'screenKey': 'studio.bank_statements',
          'title': 'Согласующий',
          'navSections': const <String>['statements'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'primary_accountant',
            'screenKey': 'studio.bank_statements',
            'title': 'Согласующий',
            'navSections': const <String>['statements'],
          },
        ],
      };
    }
    return <String, Object?>{
      'orgId': _orgA,
      'orgTitle': 'Org Synthetic',
      'role': activeRole,
      'permissionsVersion': 'p7',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'bank_statements',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': const <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'bank.statements',
            'title': 'Выписки',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': <Object?>[],
            },
          },
        },
      },
    };
  }
}

final class _BulkShellImportSource implements BankStatementImportDataSource {
  @override
  Future<List<BankAccountOption>> listAccounts({required String orgId}) async =>
      const <BankAccountOption>[
        BankAccountOption(
          accountId: _accId,
          account20: '40702810000000000001',
          connectionId: _connId,
          label: 'Счёт RUB',
          currency: 'RUB',
        ),
      ];

  @override
  Future<BankStatementPreview> stageFile({
    required String orgId,
    required BankAccountOption account,
    required BankPickedFile file,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankSyncJobStatus> requestSync({
    required String orgId,
    required BankAccountOption account,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankSyncJobStatus> lookupByIntent({required String orgId, required String intentKey}) =>
      throw UnimplementedError();

  @override
  Future<BankAcceptanceReceipt> acceptSelection({
    required String orgId,
    required BankStatementPreview preview,
    required List<int> selectedIndices,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankAcceptanceReceipt?> readReceipt({required String orgId, required String intentKey}) async =>
      null;

  @override
  Future<List<BankUnprocessedItem>> readUnprocessed({
    required String orgId,
    required String intentKey,
  }) async =>
      const <BankUnprocessedItem>[];
}

final class _BulkShellHistorySource implements BankHistoryDataSource {
  @override
  Future<BankHistoryPage> loadMovements({
    required String orgId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    String attemptKeySearch = '',
    String? cursor,
    int limit = 50,
  }) async {
    final items = List<BankHistoryMovement>.generate(50, (i) {
      final hasArticle = i < 47;
      return BankHistoryMovement(
        id: _txId(i),
        accountId: _accId,
        bookingDate: '2026-12-21',
        isCredit: false,
        amount: const BankMoney(minor: '10000', currency: 'RUB'),
        purpose: 'Оплата $i',
        counterpartyInn: '7701000001',
        disposition: hasArticle ? BankEntryDisposition.newEntry : BankEntryDisposition.pendingReview,
        version: 1,
        sources: const <MovementSourceRef>[],
        articleRevisions: hasArticle
            ? const <BankArticleRevision>[
                BankArticleRevision(
                  version: 1,
                  articleCode: '60.01',
                  articleLabel: 'Поставщики',
                  authorId: 'usr_acc_1',
                  roleId: 'accountant',
                  recordedAt: '2026-12-21',
                  reason: 'Auto proposal',
                ),
              ]
            : const <BankArticleRevision>[],
      );
    });
    return BankHistoryPage(
      orgId: orgId,
      accountId: _accId,
      periodStart: '2026-12-21',
      periodEnd: '2026-12-21',
      snapshotVersion: 1,
      lastConfirmedVersion: 1,
      totalMatching: 50,
      hasMore: false,
      items: items,
    );
  }

  @override
  Future<BankHistoryMovement> saveArticleRevision({
    required String orgId,
    required String txId,
    required int expectedVersion,
    required String articleCode,
    required String articleLabel,
    required String reason,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankHistoryMovement> decideDispute({
    required String orgId,
    required String disputeId,
    required String txId,
    required int expectedRevision,
    required String decisionKind,
    String? targetTxId,
    String? bankEvidenceRef,
    required String reason,
    required String intentKey,
  }) =>
      throw UnimplementedError();

  @override
  Future<BankHistoryMovement> rereadMovement({required String orgId, required String txId}) =>
      throw UnimplementedError();
}
