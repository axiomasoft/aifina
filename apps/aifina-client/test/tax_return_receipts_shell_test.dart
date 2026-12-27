import 'dart:async';
import 'dart:convert';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/tax_return_export_controller.dart';
import 'package:aifina_client/src/shell/tax_return_receipts_controller.dart';
import 'package:aifina_client/src/shell/tax_return_receipts_http_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _returnR1 = 'tax_01J000000000000000000000R1';
const _returnR2 = 'tax_01J000000000000000000000R2';
const _returnR3 = 'tax_01J000000000000000000000R3';
const _subS1 = 'tax_01J000000000000000000000S1';
const _subS2 = 'tax_01J000000000000000000000S2';
const _subS3 = 'tax_01J000000000000000000000S3';
const _shaR2 = '2222222222222222222222222222222222222222222222222222222222222222';

final class _FakeReceiptsSource implements TaxReturnReceiptsDataSource {
  _FakeReceiptsSource({
    required this.onHistory,
    required this.onOutbox,
  });

  final Future<TaxReceiptHistoryResult> Function({
    required String orgId,
    required String attemptKey,
    required String submissionId,
    required String returnId,
  }) onHistory;

  final Future<TaxOutboxPageResult> Function({
    required String orgId,
    required String afterId,
    required int limit,
  }) onOutbox;

  int historyCalls = 0;
  int outboxCalls = 0;

  @override
  Future<TaxReceiptHistoryResult> lookupHistory({
    required String orgId,
    String attemptKey = '',
    String submissionId = '',
    String returnId = '',
  }) {
    historyCalls++;
    return onHistory(
      orgId: orgId,
      attemptKey: attemptKey,
      submissionId: submissionId,
      returnId: returnId,
    );
  }

  @override
  Future<TaxOutboxPageResult> loadOutboxPage({
    required String orgId,
    String afterId = '',
    int limit = 100,
  }) {
    outboxCalls++;
    return onOutbox(orgId: orgId, afterId: afterId, limit: limit);
  }
}

final class _FakeExportSource implements TaxReturnExportDataSource {
  @override
  Future<List<TaxReturnSnapshotItem>> listSnapshots({
    required String orgId,
    required String permissionsVersion,
  }) async => orgId == _orgA
      ? const <TaxReturnSnapshotItem>[
          TaxReturnSnapshotItem(
            returnId: _returnR2,
            label: 'R2',
            orgId: _orgA,
            formKnd: '1151001',
            formVersion: '5.12',
            reportingPeriod: '2026-12',
            monthSlice: 'M2',
            ruleRevision: 'r1',
            status: TaxReturnStatus.rejected,
            contentSha256: _shaR2,
            baseAmount: TaxReturnMoney(minor: '1024000', currency: 'RUB'),
            taxAmount: TaxReturnMoney(minor: '102400', currency: 'RUB'),
            receiptId: _subS2,
            registers: <TaxReturnRegisterLink>[],
          ),
        ]
      : const <TaxReturnSnapshotItem>[];

  @override
  Future<Map<String, Object?>> exportReturn({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    required String attemptKey,
    required String permissionsVersion,
  }) async => throw UnimplementedError();

  @override
  Future<Map<String, Object?>?> reconcileExport({
    required String orgId,
    required String attemptKey,
    required String permissionsVersion,
  }) async => null;

  @override
  Future<TaxReturnArchiveSummary> inspectArchive({
    required String orgId,
    required String permissionsVersion,
  }) async => throw UnimplementedError();
}

final class _MinimalPersonaApi implements PersonaTransport {
  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    const chief = <String, Object?>{
      'role': 'chief_accountant',
      'screenKey': 'studio.chief_workbench',
      'title': 'Главный бухгалтер',
      'navSections': <String>['primary_docs', 'ledger', 'reports'],
      'rowHeightPx': 36,
    };
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'orgTitle': 'ООО «Север»',
        'period': '2026-12',
        'freshness': 'Снимок p7',
        'permissionsVersion': 'p7',
        'active': chief,
        'destinations': <PersonaJson>[chief],
        'help': <String>['Помощь'],
      };
    }
    return <String, Object?>{
      'orgId': _orgA,
      'orgTitle': 'ООО «Север»',
      'role': 'chief_accountant',
      'period': '2026-12',
      'permissionsVersion': 'p7',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'studio.chief_workbench',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.chief_workbench',
            'title': 'Главный бухгалтер',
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

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => throw UnimplementedError();
}

void main() {
  test('Z175/Z176/Z177/Z178: distinguishes channel states, stages, conflict hold, and separate versions', () async {
    var mode = 'unconfigured';
    final src = _FakeReceiptsSource(
      onHistory: ({
        required orgId,
        required attemptKey,
        required submissionId,
        required returnId,
      }) async {
        if (mode == 'outbound_violation') {
          return const TaxReceiptHistoryResult(
            items: <TaxReceiptHistoryItem>[],
            checkedAtMs: 1_700_000_001_000,
            outboundTriggered: true,
            signingRequired: false,
          );
        }
        if (mode == 'unconfigured') {
          return const TaxReceiptHistoryResult(
            items: <TaxReceiptHistoryItem>[
              TaxReceiptHistoryItem(
                attemptKey: 'Q2',
                submissionId: _subS2,
                returnId: _returnR2,
                rawState: 'OPERATOR_UNCONFIGURED',
                evidenceStatus: 'UNVERIFIED_LEGACY',
                needsReconciliation: false,
              ),
            ],
            checkedAtMs: 1_700_000_002_000,
            outboundTriggered: false,
            signingRequired: false,
          );
        }
        if (mode == 'sent') {
          return const TaxReceiptHistoryResult(
            items: <TaxReceiptHistoryItem>[
              TaxReceiptHistoryItem(
                attemptKey: 'Q2',
                submissionId: _subS2,
                returnId: _returnR2,
                rawState: 'SENT',
                evidenceStatus: 'UNVERIFIED_LEGACY',
                needsReconciliation: true,
              ),
            ],
            checkedAtMs: 1_700_000_003_000,
            outboundTriggered: false,
            signingRequired: false,
          );
        }
        return const TaxReceiptHistoryResult(
          items: <TaxReceiptHistoryItem>[
            TaxReceiptHistoryItem(
              attemptKey: 'Q2',
              submissionId: _subS2,
              returnId: _returnR2,
              rawState: 'REJECTED',
              confirmedTerminalStage: 'REJECTED',
              evidenceStatus: 'CONFLICT_HOLD',
              needsReconciliation: false,
              operatorName: 'ASTRAL_PLATFORM',
              operatorDocflowId: 'df_s2',
              discrepancyCount: 1,
              events: <TaxReceiptStageEvent>[
                TaxReceiptStageEvent(
                  id: 'e1',
                  messageId: 'm1',
                  stage: 'DELIVERED_OPERATOR',
                  evidenceStatus: 'CONFIRMED_EVIDENCE',
                ),
                TaxReceiptStageEvent(
                  id: 'e2',
                  messageId: 'm2',
                  stage: 'RECEIVED_FNS',
                  evidenceStatus: 'CONFIRMED_EVIDENCE',
                ),
                TaxReceiptStageEvent(
                  id: 'e3',
                  messageId: 'm3',
                  stage: 'CLARIFICATION_REQUESTED',
                  evidenceStatus: 'CONFIRMED_EVIDENCE',
                ),
                TaxReceiptStageEvent(
                  id: 'e4',
                  messageId: 'm4',
                  stage: 'REJECTED',
                  evidenceStatus: 'CONFIRMED_EVIDENCE',
                  reasonCode: 'ERR_CONTROL_SUM',
                ),
              ],
              discrepancies: <TaxReceiptDiscrepancy>[
                TaxReceiptDiscrepancy(
                  id: 'd1',
                  discrepancyKind: 'CONFLICTING_TERMINAL',
                  existingTerminalStage: 'REJECTED',
                  incomingStage: 'ACCEPTED',
                  detail: 'conflicting duplicate',
                ),
              ],
            ),
            TaxReceiptHistoryItem(
              attemptKey: 'Q3',
              submissionId: _subS3,
              returnId: _returnR3,
              rawState: 'ACCEPTED',
              confirmedTerminalStage: 'ACCEPTED',
              evidenceStatus: 'CONFIRMED_EVIDENCE',
              needsReconciliation: false,
              operatorName: 'ASTRAL_PLATFORM',
              operatorDocflowId: 'df_s3',
            ),
          ],
          checkedAtMs: 1_700_000_004_000,
          outboundTriggered: false,
          signingRequired: false,
        );
      },
      onOutbox: ({required orgId, required afterId, required limit}) async =>
          throw UnimplementedError(),
    );

    final ctrl = TaxReturnReceiptsController();
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');

    await ctrl.lookupHistory(src, attemptKey: 'Q2');
    expect(ctrl.historyItems.single.channelNotice, TaxChannelNotice.operatorUnconfigured);
    expect(ctrl.outboundTriggered, isFalse);
    expect(ctrl.signingRequired, isFalse);

    mode = 'sent';
    await ctrl.lookupHistory(src, attemptKey: 'Q2');
    expect(ctrl.historyItems.single.channelNotice, TaxChannelNotice.sentNeedsReconcile);
    expect(ctrl.historyItems.single.needsReconciliation, isTrue);

    mode = 'stages';
    await ctrl.lookupHistory(src, returnId: _returnR2);
    expect(ctrl.historyItems.length, 2);
    expect(ctrl.historyItems[0].isRejected, isTrue);
    expect(ctrl.historyItems[0].hasConflict, isTrue);
    expect(ctrl.historyItems[0].channelNotice, TaxChannelNotice.conflictHold);
    expect(ctrl.historyItems[0].events.length, 4);
    expect(ctrl.historyItems[1].returnId, _returnR3);
    expect(ctrl.historyItems[1].isAccepted, isTrue);

    // Reject read response that violates read-only contract
    mode = 'outbound_violation';
    await ctrl.lookupHistory(src, attemptKey: 'Q2');
    expect(ctrl.errorCode, 'aifina.tks.read_contract_violation');
  });

  test('Z180: keyset pagination observes all 101 unique items, updates row 1, detects incomplete tail', () async {
    var mode = 'ok';
    final src = _FakeReceiptsSource(
      onHistory: ({
        required orgId,
        required attemptKey,
        required submissionId,
        required returnId,
      }) async => throw UnimplementedError(),
      onOutbox: ({required orgId, required afterId, required limit}) async {
        if (mode == 'stalled') {
          return TaxOutboxPageResult(
            items: const <TaxOutboxRow>[TaxOutboxRow(id: 'tax_001', state: 'QUEUED')],
            nextCursor: afterId.isEmpty ? 'tax_001' : afterId, // cursor did not advance!
            hasMore: true,
            complete: false,
            requestedLimit: limit,
          );
        }
        if (afterId.isEmpty) {
          return TaxOutboxPageResult(
            items: <TaxOutboxRow>[
              for (var i = 1; i <= 100; i++)
                TaxOutboxRow(
                  id: 'tax_${i.toString().padLeft(3, '0')}',
                  state: 'QUEUED',
                ),
            ],
            nextCursor: 'tax_100',
            hasMore: true,
            complete: false,
            requestedLimit: 100,
          );
        }
        // Page 2 includes updated row 1 (deduplicated) + row 101!
        return const TaxOutboxPageResult(
          items: <TaxOutboxRow>[
            TaxOutboxRow(id: 'tax_001', state: 'ACCEPTED'),
            TaxOutboxRow(id: 'tax_101', state: 'SENT'),
          ],
          nextCursor: null,
          hasMore: false,
          complete: true,
          requestedLimit: 100,
        );
      },
    );

    final ctrl = TaxReturnReceiptsController();
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7');

    await ctrl.loadOutboxPage(src, reset: true);
    expect(ctrl.outboxItems.length, 100);
    expect(ctrl.hasMore, isTrue);

    await ctrl.loadOutboxPage(src);
    expect(ctrl.outboxItems.length, 101);
    expect(ctrl.hasMore, isFalse);
    expect(ctrl.listComplete, isTrue);
    expect(ctrl.outboxItems.firstWhere((r) => r.id == 'tax_001').state, 'ACCEPTED');
    expect(ctrl.outboxItems.any((r) => r.id == 'tax_101'), isTrue);

    // Stalled cursor on page 2 must NEVER silently drop tail or declare queue empty
    mode = 'stalled';
    await ctrl.loadOutboxPage(src, reset: true); // cursor advances '' -> 'tax_001'
    await ctrl.loadOutboxPage(src); // cursor stalls 'tax_001' -> 'tax_001'
    expect(ctrl.tailIncomplete, isTrue);
    expect(ctrl.errorCode, 'aifina.tks.incomplete_page');
    expect(ctrl.status, TaxReceiptsStatus.error);
  });

  test('Z182/Z184: late drop on role change, 403 hides details, old client 0.9 retains read-only history', () async {
    final gate = Completer<TaxReceiptHistoryResult>();
    final src = _FakeReceiptsSource(
      onHistory: ({
        required orgId,
        required attemptKey,
        required submissionId,
        required returnId,
      }) => gate.future,
      onOutbox: ({required orgId, required afterId, required limit}) async =>
          throw UnimplementedError(),
    );

    final ctrl = TaxReturnReceiptsController();
    ctrl.bindContext(orgId: _orgA, roleId: 'chief_accountant', permissionsVersion: 'p7', clientVersion: '0.9');
    final inflight = ctrl.lookupHistory(src, attemptKey: 'Q1');
    ctrl.bindContext(orgId: _orgA, roleId: 'external_auditor', permissionsVersion: 'p7', clientVersion: '0.9');
    gate.complete(
      const TaxReceiptHistoryResult(
        items: <TaxReceiptHistoryItem>[
          TaxReceiptHistoryItem(
            attemptKey: 'Q1',
            submissionId: _subS1,
            returnId: _returnR1,
            rawState: 'ACCEPTED',
            confirmedTerminalStage: 'ACCEPTED',
            evidenceStatus: 'CONFIRMED_EVIDENCE',
            needsReconciliation: false,
          ),
        ],
        checkedAtMs: 1_700_000_000_000,
        outboundTriggered: false,
        signingRequired: false,
      ),
    );
    await inflight;
    expect(ctrl.historyItems, isEmpty);

    // Old client 0.9 still reads history
    final okSrc = _FakeReceiptsSource(
      onHistory: ({
        required orgId,
        required attemptKey,
        required submissionId,
        required returnId,
      }) async => const TaxReceiptHistoryResult(
        items: <TaxReceiptHistoryItem>[
          TaxReceiptHistoryItem(
            attemptKey: 'Q1',
            submissionId: _subS1,
            returnId: _returnR1,
            rawState: 'ACCEPTED',
            confirmedTerminalStage: 'ACCEPTED',
            evidenceStatus: 'CONFIRMED_EVIDENCE',
            needsReconciliation: false,
          ),
        ],
        checkedAtMs: 1_700_000_005_000,
        outboundTriggered: false,
        signingRequired: false,
      ),
      onOutbox: src.onOutbox,
    );
    await ctrl.lookupHistory(okSrc, attemptKey: 'Q1');
    expect(ctrl.status, TaxReceiptsStatus.ok);
    expect(ctrl.historyItems.single.submissionId, _subS1);

    // 403 revocation hides history details
    final denySrc = _FakeReceiptsSource(
      onHistory: ({
        required orgId,
        required attemptKey,
        required submissionId,
        required returnId,
      }) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:authz:denied',
        code: 'aifina.authz.access_denied',
        status: 403,
        title: 'Forbidden',
        detail: kTaxReceiptsMsgForbidden,
      ),
      onOutbox: src.onOutbox,
    );
    await ctrl.lookupHistory(denySrc, attemptKey: 'Q1');
    expect(ctrl.status, TaxReceiptsStatus.forbidden);
    expect(ctrl.historyItems, isEmpty);

    // Org switch wipes query
    ctrl.bindContext(orgId: _orgB, roleId: 'chief_accountant', permissionsVersion: 'p8');
    expect(ctrl.searchAttemptKey, isEmpty);
  });

  testWidgets('Shell J30a: search Q2, view rejected stages & conflict, narrow back, resize keeps state', (tester) async {
    tester.view.physicalSize = const Size(1024, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final src = _FakeReceiptsSource(
      onHistory: ({
        required orgId,
        required attemptKey,
        required submissionId,
        required returnId,
      }) async => const TaxReceiptHistoryResult(
        items: <TaxReceiptHistoryItem>[
          TaxReceiptHistoryItem(
            attemptKey: 'Q2',
            submissionId: _subS2,
            returnId: _returnR2,
            rawState: 'REJECTED',
            confirmedTerminalStage: 'REJECTED',
            evidenceStatus: 'CONFLICT_HOLD',
            needsReconciliation: false,
            operatorName: 'ASTRAL_PLATFORM',
            operatorDocflowId: 'df_s2',
            discrepancyCount: 1,
            events: <TaxReceiptStageEvent>[
              TaxReceiptStageEvent(
                id: 'e1',
                messageId: 'm1',
                stage: 'REJECTED',
                evidenceStatus: 'CONFIRMED_EVIDENCE',
                reasonCode: 'ERR_KS',
              ),
            ],
            discrepancies: <TaxReceiptDiscrepancy>[
              TaxReceiptDiscrepancy(
                id: 'd1',
                discrepancyKind: 'CONFLICTING_TERMINAL',
                existingTerminalStage: 'REJECTED',
                incomingStage: 'ACCEPTED',
                detail: 'mismatch',
              ),
            ],
          ),
        ],
        checkedAtMs: 1_700_000_009_000,
        outboundTriggered: false,
        signingRequired: false,
      ),
      onOutbox: ({required orgId, required afterId, required limit}) async =>
          const TaxOutboxPageResult(
            items: <TaxOutboxRow>[TaxOutboxRow(id: _subS2, state: 'REJECTED')],
            nextCursor: null,
            hasMore: false,
            complete: true,
            requestedLimit: 100,
          ),
    );

    await tester.pumpWidget(
      WidgetsApp(
        color: const Color(0xFFFFFFFF),
        builder: (_, _) => AfDualPersonaShell(
          api: _MinimalPersonaApi(),
          orgId: _orgA,
          initialSection: 'reports',
          account: const SizedBox.shrink(),
          taxReturnExportSource: _FakeExportSource(),
          taxReturnReceiptsSource: src,
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.ensureVisible(find.byKey(const ValueKey('tax_receipts_query_input')));
    await tester.enterText(find.byKey(const ValueKey('tax_receipts_query_input')), 'Q2');
    await tester.tap(find.byKey(const ValueKey('tax_receipts_search_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_receipt_row_$_subS2')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_receipt_amend_$_subS2')), findsOneWidget);

    await tester.ensureVisible(find.byKey(const ValueKey('tax_receipt_open_$_subS2')));
    await tester.tap(find.byKey(const ValueKey('tax_receipt_open_$_subS2')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_receipt_detail_$_subS2')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_receipt_conflict_banner')), findsOneWidget);

    // Resize narrow -> wide keeps detail open
    tester.view.physicalSize = const Size(1440, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_receipt_detail_$_subS2')), findsOneWidget);

    // Explicit Back returns to list
    await tester.ensureVisible(find.byKey(const ValueKey('tax_receipts_back_btn')));
    await tester.tap(find.byKey(const ValueKey('tax_receipts_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_receipt_detail_$_subS2')), findsNothing);
    expect(find.byKey(const ValueKey('tax_receipt_row_$_subS2')), findsOneWidget);
  });

  test('HttpTaxReturnReceiptsDataSource calls real history and outbox.page routes with org check', () async {
    final seen = <Uri>[];
    var replyBody = <String, Object?>{};
    final ws = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:0'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        seen.add(uri);
        return (statusCode: 200, body: replyBody);
      },
    );
    final http = HttpTaxReturnReceiptsDataSource(HttpPersonaTransport(ws));

    replyBody = <String, Object?>{
      'data': <String, Object?>{
        'items': <Object?>[
          <String, Object?>{
            'attemptKey': 'Q2',
            'submissionId': _subS2,
            'returnId': _returnR2,
            'rawState': 'REJECTED',
            'confirmedTerminalStage': 'REJECTED',
            'evidenceStatus': 'CONFIRMED_EVIDENCE',
            'needsReconciliation': false,
          },
        ],
        'checkedAtMs': 1_700_000_099_000,
        'outboundTriggered': false,
        'signingRequired': false,
      },
    };
    final h = await http.lookupHistory(orgId: _orgA, attemptKey: 'Q2');
    expect(seen.last.path, '/api/v1/tax/returns/history');
    expect(seen.last.queryParameters['attemptKey'], 'Q2');
    expect(h.items.single.submissionId, _subS2);

    replyBody = <String, Object?>{
      'data': <String, Object?>{
        'items': <Object?>[
          <String, Object?>{'id': _subS2, 'state': 'QUEUED'},
        ],
        'nextCursor': _subS2,
        'hasMore': true,
        'complete': false,
        'requestedLimit': 100,
      },
    };
    final p = await http.loadOutboxPage(orgId: _orgA, afterId: _subS1, limit: 100);
    expect(seen.last.path, '/api/v1/metadata/views/ru.tks.outbox.page');
    final filters = jsonDecode(seen.last.queryParameters['filters']!) as Map<String, Object?>;
    expect(filters['afterId'], _subS1);
    expect(p.hasMore, isTrue);

    // Org mismatch rejected with 403
    replyBody = <String, Object?>{
      'data': <String, Object?>{
        'orgId': _orgB,
        'items': <Object?>[],
      },
    };
    await expectLater(
      () => http.lookupHistory(orgId: _orgA, attemptKey: 'Q2'),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
    );
  });
}
